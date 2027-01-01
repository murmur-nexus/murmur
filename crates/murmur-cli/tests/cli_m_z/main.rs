//! Integration tests that drive `mur`, and any other program, as child processes only: no test
//! here stages or launches a session in this process or changes process-wide state (environment,
//! signal dispositions, resource limits, the working directory). Under `cargo test` the tests of
//! every file below are threads of one process, so that rule is what lets them share it. The one
//! exception is the cgroup: a host-support check (`common::skip_without_host_support`,
//! `common::cgroup_delegation_available`) moves this process into a delegated scope of its own,
//! and every child started after it inherits that scope, so a file whose tests assert on the
//! cgroup `mur` starts in keeps its own binary.
//!
//! Files are split across `cli_a_l` and `cli_m_z` by first letter. A test file that stages a
//! session in-process belongs in `in_process_a_l` or `in_process_m_z`; one that changes other
//! process-wide state keeps its own `[[test]]` target in `Cargo.toml`, with its reason there.
//! Add a file by declaring it below as `#[path = "../<file>.rs"] mod <file>;`, in sorted order:
//! `autotests = false` builds no file that is not declared, and `scripts/test-classes.py check`
//! fails on one. Its tests are then `<file>::<test>`, and `tests/common` is `crate::common`.

#[path = "../common/mod.rs"]
mod common;

#[path = "../model_limits.rs"]
mod model_limits;
#[path = "../native_refusal.rs"]
mod native_refusal;
#[path = "../no_registry_service.rs"]
mod no_registry_service;
#[path = "../output_cap.rs"]
mod output_cap;
#[path = "../parallel_contexts.rs"]
mod parallel_contexts;
#[path = "../pinned_programs.rs"]
mod pinned_programs;
#[path = "../plan_tool.rs"]
mod plan_tool;
#[path = "../precompile_cmd.rs"]
mod precompile_cmd;
#[path = "../preopens.rs"]
mod preopens;
#[path = "../process_containment.rs"]
mod process_containment;
#[path = "../process_driver.rs"]
mod process_driver;
#[path = "../process_runner.rs"]
mod process_runner;
#[path = "../process_sessions.rs"]
mod process_sessions;
#[path = "../provider_tool_names.rs"]
mod provider_tool_names;
#[path = "../publish_install.rs"]
mod publish_install;
#[path = "../read_only_scope.rs"]
mod read_only_scope;
#[path = "../record_check.rs"]
mod record_check;
#[path = "../regress_reserved_pins.rs"]
mod regress_reserved_pins;
#[path = "../reserved_tool_names.rs"]
mod reserved_tool_names;
#[path = "../resume.rs"]
mod resume;
#[path = "../retention.rs"]
mod retention;
#[path = "../roost_restart.rs"]
mod roost_restart;
#[path = "../roster.rs"]
mod roster;
#[path = "../run_output.rs"]
mod run_output;
#[path = "../runtime_origin.rs"]
mod runtime_origin;
#[path = "../sandbox_exec_dumpable.rs"]
mod sandbox_exec_dumpable;
#[path = "../scoped_names.rs"]
mod scoped_names;
#[path = "../sealed_and_io_max_reporting.rs"]
mod sealed_and_io_max_reporting;
#[path = "../search_cmd.rs"]
mod search_cmd;
#[path = "../secret_shaped_env.rs"]
mod secret_shaped_env;
#[path = "../session_address_any_folder.rs"]
mod session_address_any_folder;
#[path = "../session_processes.rs"]
mod session_processes;
#[path = "../source_resolution.rs"]
mod source_resolution;
#[path = "../spawn_registration.rs"]
mod spawn_registration;
#[path = "../state.rs"]
mod state;
#[path = "../streaming_protocol_doc.rs"]
mod streaming_protocol_doc;
#[path = "../supervisor_workers.rs"]
mod supervisor_workers;
#[path = "../tool_local_source.rs"]
mod tool_local_source;
#[path = "../topology_cmd.rs"]
mod topology_cmd;
#[path = "../trace_attach.rs"]
mod trace_attach;
#[path = "../trace_cmd.rs"]
mod trace_cmd;
#[path = "../trace_export.rs"]
mod trace_export;
#[path = "../trace_list.rs"]
mod trace_list;
#[path = "../trace_rm.rs"]
mod trace_rm;
#[path = "../truncated_turn.rs"]
mod truncated_turn;
#[path = "../trust_store_scope.rs"]
mod trust_store_scope;
#[path = "../unconfined.rs"]
mod unconfined;
#[path = "../unknown_manifest_keys.rs"]
mod unknown_manifest_keys;
#[path = "../user_scope.rs"]
mod user_scope;
#[path = "../version_cmd.rs"]
mod version_cmd;
#[path = "../version_cmd_without_git.rs"]
mod version_cmd_without_git;
#[path = "../wasm_roots.rs"]
mod wasm_roots;
#[path = "../wit_contracts.rs"]
mod wit_contracts;
#[path = "../wit_level.rs"]
mod wit_level;
