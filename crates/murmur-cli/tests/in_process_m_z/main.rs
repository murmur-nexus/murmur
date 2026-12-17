//! Integration tests in which at least one test stages or launches a session inside this process.
//! Staging resolves `$HOME` from the process's environment, so `tests/common` points it once per
//! process at one scratch home (`common::process_home()`), and every file here stages under that
//! home. No file here changes other process-wide state in a process it shares with other tests.
//! Under `cargo test` the tests of every file below are threads of one process and share that
//! home, so a test picks out what is its own there by a name only it uses, and neither deletes nor
//! counts anything other files' sessions write.
//!
//! Files are split across `in_process_a_l` and `in_process_m_z` by first letter. A file whose
//! tests only run child processes belongs in `cli_a_l` or `cli_m_z`; one that sets any other
//! environment variable or a signal disposition, asserts on a process-wide counter, or asserts on
//! or deletes what other files write under `$HOME` keeps its own `[[test]]` target in
//! `Cargo.toml`, with its reason there. Add a file by declaring it below as
//! `#[path = "../<file>.rs"] mod <file>;`, in sorted order: `autotests = false` builds no file
//! that is not declared, and `scripts/test-classes.py check` fails on one. Its tests are then
//! `<file>::<test>`, and `tests/common` is `crate::common`.

#[path = "../common/mod.rs"]
mod common;

#[path = "../mark_delivered.rs"]
mod mark_delivered;
#[path = "../murmur_md.rs"]
mod murmur_md;
#[path = "../peer_handoff.rs"]
mod peer_handoff;
#[path = "../peer_tasks.rs"]
mod peer_tasks;
#[path = "../process_a2a_parity.rs"]
mod process_a2a_parity;
#[path = "../process_gate.rs"]
mod process_gate;
#[path = "../protected_paths.rs"]
mod protected_paths;
#[path = "../provider_tool.rs"]
mod provider_tool;
#[path = "../ps_stop.rs"]
mod ps_stop;
#[path = "../recipe.rs"]
mod recipe;
#[path = "../record_seal.rs"]
mod record_seal;
#[path = "../records_dir.rs"]
mod records_dir;
#[path = "../reopen_stream.rs"]
mod reopen_stream;
#[path = "../required_fields.rs"]
mod required_fields;
#[path = "../resource_plane.rs"]
mod resource_plane;
#[path = "../run.rs"]
mod run;
#[path = "../seed_context.rs"]
mod seed_context;
#[path = "../session_network_namespace.rs"]
mod session_network_namespace;
#[path = "../session_status.rs"]
mod session_status;
#[path = "../session_temp_folder.rs"]
mod session_temp_folder;
#[path = "../shell.rs"]
mod shell;
#[path = "../shell_desc_driver.rs"]
mod shell_desc_driver;
#[path = "../skill_local_source.rs"]
mod skill_local_source;
#[path = "../spawner_lifeline.rs"]
mod spawner_lifeline;
#[path = "../spawner_lifeline_kill.rs"]
mod spawner_lifeline_kill;
#[path = "../streaming.rs"]
mod streaming;
#[path = "../structured_schema.rs"]
mod structured_schema;
#[path = "../system_prompt.rs"]
mod system_prompt;
#[path = "../task_outcome.rs"]
mod task_outcome;
#[path = "../trace_capture.rs"]
mod trace_capture;
#[path = "../untrusted_fence.rs"]
mod untrusted_fence;
#[path = "../usage_reporting.rs"]
mod usage_reporting;
#[path = "../watch_heartbeat.rs"]
mod watch_heartbeat;
#[path = "../workdir_cap_scenario6.rs"]
mod workdir_cap_scenario6;
#[path = "../workdir_writes.rs"]
mod workdir_writes;
