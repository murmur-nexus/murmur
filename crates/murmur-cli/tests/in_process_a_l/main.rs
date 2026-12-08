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

#[path = "../a2a.rs"]
mod a2a;
#[path = "../a2a_v1_door.rs"]
mod a2a_v1_door;
#[path = "../a2a_v1_method_table.rs"]
mod a2a_v1_method_table;
#[path = "../a2a_v1_stream.rs"]
mod a2a_v1_stream;
#[path = "../a2a_v1_tasks.rs"]
mod a2a_v1_tasks;
#[path = "../a2a_wire_conformance.rs"]
mod a2a_wire_conformance;
#[path = "../bootstrap.rs"]
mod bootstrap;
#[path = "../build_skill.rs"]
mod build_skill;
#[path = "../cancel.rs"]
mod cancel;
#[path = "../capsule_block.rs"]
mod capsule_block;
#[path = "../compaction.rs"]
mod compaction;
#[path = "../completion_lane.rs"]
mod completion_lane;
#[path = "../continuation.rs"]
mod continuation;
#[path = "../declared_needs.rs"]
mod declared_needs;
#[path = "../deny.rs"]
mod deny;
#[path = "../doctor_cmd.rs"]
mod doctor_cmd;
#[path = "../done_check.rs"]
mod done_check;
#[path = "../door_auth.rs"]
mod door_auth;
#[path = "../door_discovery.rs"]
mod door_discovery;
#[path = "../door_token.rs"]
mod door_token;
#[path = "../driver_switch.rs"]
mod driver_switch;
#[path = "../event_id_cursor.rs"]
mod event_id_cursor;
#[path = "../formation_calls.rs"]
mod formation_calls;
#[path = "../formation_channel.rs"]
mod formation_channel;
#[path = "../formation_credentials.rs"]
mod formation_credentials;
#[path = "../formation_launch.rs"]
mod formation_launch;
#[path = "../formation_lifeline.rs"]
mod formation_lifeline;
#[path = "../formation_retention.rs"]
mod formation_retention;
#[path = "../graduation.rs"]
mod graduation;
#[path = "../identity.rs"]
mod identity;
#[path = "../images.rs"]
mod images;
#[path = "../input_required.rs"]
mod input_required;
#[path = "../instruction_files.rs"]
mod instruction_files;
#[path = "../json_launch.rs"]
mod json_launch;
#[path = "../keep_working.rs"]
mod keep_working;
#[path = "../launch_task.rs"]
mod launch_task;
#[path = "../lifecycle.rs"]
mod lifecycle;
