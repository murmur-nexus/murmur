//! `session_end.resources_used`: what a contained `mur run` records it reached against each
//! resource limit, for a session that ends well and for one its work folder ceiling ended.

use crate::common;

use std::{fs, path::Path, path::PathBuf, process::Output};

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

use common::ScriptedServer;

const DRIVER_NAME: &str = "local/murmur-driver-anthropic";
const DRIVER_VERSION: &str = "0.1.4";
const MIB: u64 = 1024 * 1024;

/// One finished session of a capsule that may run `bash`, `head`, `tail` and `wc`.
struct Session {
    output: Output,
    records: PathBuf,
    used: Value,
    _home: TempDir,
}

/// Runs `commands` as one `bash` call each, then ends the turn, under the declared `resources`.
fn run(commands: &[&str], resources: &str) -> Session {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let mut responses: Vec<String> = commands
        .iter()
        .enumerate()
        .map(|(index, command)| {
            common::tool_use_response(
                &format!("toolu_{index}"),
                "bash",
                json!({ "command": command }),
            )
        })
        .collect();
    responses.push(
        json!({
            "id": "msg_end",
            "type": "message",
            "role": "assistant",
            "model": "test-model",
            "content": [{"type": "text", "text": "done"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 1, "output_tokens": 1}
        })
        .to_string(),
    );
    let server = ScriptedServer::start(responses);
    let endpoint = &server.endpoint;
    let driver = common::create_driver_artifact(
        project.path(),
        DRIVER_NAME,
        DRIVER_VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    common::publish_local(&home, &driver).success();
    let manifest = project.path().join("murmur.yaml");
    fs::write(
        &manifest,
        format!(
            "name: measured\nversion: 0.1.0\n\
             artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    \
             runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
             capabilities:\n  shell:\n    allow: [bash, head, tail, wc]\n  resources:\n\
             {resources}\
             inference:\n  transport: http\n  model: test-model\n  \
             driver:\n    artifact: {DRIVER_NAME}\n"
        ),
    )
    .unwrap();

    let output = mur(home.path())
        .args(["run", "--manifest", manifest.to_str().unwrap()])
        .args(["--task", "Measure.", "--verbose", "--no-env-file"])
        .output()
        .unwrap();
    let records = common::parse_records_from_stdout(&String::from_utf8_lossy(&output.stdout));
    let trace = common::read_whole_trace(&records.join("trace.jsonl"));
    let end = trace.last().unwrap();
    assert_eq!(end["event_type"], "session_end", "{end}");
    let used = end["resources_used"].clone();
    mur(home.path())
        .args(["trace", "verify", records.to_str().unwrap()])
        .assert()
        .success();
    Session {
        output,
        records,
        used,
        _home: home,
    }
}

fn mur(home: &Path) -> Command {
    let mut command = Command::cargo_bin("mur").unwrap();
    command.env("HOME", home);
    command
}

/// Whether this process's own cgroup, a sibling of the session's once
/// [`common::skip_without_host_support`] has run, has the counter `file`.
fn kernel_keeps(file: &str) -> bool {
    let own = fs::read_to_string("/proc/self/cgroup").unwrap();
    let path = own
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .expect("a cgroup v2 path");
    Path::new("/sys/fs/cgroup").join(path).join(file).exists()
}

#[test]
fn ns_a_session_records_what_each_limit_it_ran_under_reached() {
    if common::skip_without_host_support(
        "ns_a_session_records_what_each_limit_it_ran_under_reached",
    ) {
        return;
    }
    // `tail -c` holds all it was asked for in memory. The file's page cache counts as memory too,
    // so a file written first would add to the peak.
    let session = run(
        &[
            "head -c 524288000 /dev/zero | tail -c 524288000 | wc -c",
            "head -c 104857600 /dev/zero > big",
        ],
        "    workdir_max_bytes: 209715200\n    cgroup_memory_bytes: 1073741824\n",
    );
    let used = &session.used;
    assert!(
        session.output.status.success(),
        "{}",
        String::from_utf8_lossy(&session.output.stderr)
    );

    let mut keys = vec!["cgroup_cpu_percent"];
    let peak = |key: &str| {
        used[key]["peak"]
            .as_u64()
            .unwrap_or_else(|| panic!("no {key} peak: {used}"))
    };
    if kernel_keeps("memory.peak") {
        keys.push("cgroup_memory_bytes");
        assert!(
            (500 * MIB..=640 * MIB).contains(&peak("cgroup_memory_bytes")),
            "{used}"
        );
        assert_eq!(used["cgroup_memory_bytes"]["limit"], json!(1024 * MIB));
    }
    if kernel_keeps("pids.peak") {
        keys.push("cgroup_pids_max");
        assert!(peak("cgroup_pids_max") >= 2, "{used}");
        assert_eq!(used["cgroup_pids_max"]["limit"], json!(256));
    }
    keys.push("workdir_max_bytes");
    assert!(
        (100 * MIB..=105 * MIB).contains(&peak("workdir_max_bytes")),
        "{used}"
    );
    assert_eq!(used["workdir_max_bytes"]["limit"], json!(200 * MIB));
    assert!(peak("cgroup_cpu_percent") >= 1, "{used}");
    assert_eq!(
        used["cgroup_cpu_percent"].get("limit"),
        Some(&Value::Null),
        "{used}"
    );

    let mut recorded: Vec<&str> = used
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    recorded.sort_unstable();
    assert_eq!(recorded, keys, "{}", session.records.display());
}

#[test]
fn ns_a_session_past_its_work_folder_ceiling_records_the_crossing_value() {
    if common::skip_without_host_support(
        "ns_a_session_past_its_work_folder_ceiling_records_the_crossing_value",
    ) {
        return;
    }
    let session = run(
        &["head -c 2097152 /dev/zero > big"],
        "    workdir_max_bytes: 1048576\n    cgroup_memory_bytes: 1073741824\n",
    );
    let stderr = String::from_utf8_lossy(&session.output.stderr);
    assert!(!session.output.status.success(), "{stderr}");
    assert!(stderr.contains("E-RUN-013"), "{stderr}");
    let used = &session.used["workdir_max_bytes"];
    let peak = used["peak"].as_u64().unwrap();
    assert!(peak > MIB, "{used}");
    assert_eq!(used["limit"], json!(MIB), "{used}");
    let error = stderr
        .lines()
        .find(|line| line.contains("E-RUN-013"))
        .unwrap();
    assert!(
        error.contains(&format!(" {peak} bytes")),
        "{used}: {stderr}"
    );
}
