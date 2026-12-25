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

#[path = "../artifact_config.rs"]
mod artifact_config;
#[path = "../auth_cmd.rs"]
mod auth_cmd;
#[path = "../beta_cmd.rs"]
mod beta_cmd;
#[path = "../browser_in_capsule.rs"]
mod browser_in_capsule;
#[path = "../build.rs"]
mod build;
#[path = "../build_cache.rs"]
mod build_cache;
#[path = "../busy_door.rs"]
mod busy_door;
#[path = "../call_deadline.rs"]
mod call_deadline;
#[path = "../capsule_limits_doc.rs"]
mod capsule_limits_doc;
#[path = "../cgroup_scope_report.rs"]
mod cgroup_scope_report;
#[path = "../cgroup_sweep.rs"]
mod cgroup_sweep;
#[path = "../closed_output.rs"]
mod closed_output;
#[path = "../code_mode.rs"]
mod code_mode;
#[path = "../code_mode_bus.rs"]
mod code_mode_bus;
#[path = "../code_mode_e2e.rs"]
mod code_mode_e2e;
#[path = "../compaction_call_settings.rs"]
mod compaction_call_settings;
#[path = "../compiled_forms.rs"]
mod compiled_forms;
#[path = "../containment.rs"]
mod containment;
#[path = "../control_surface.rs"]
mod control_surface;
#[path = "../conversation.rs"]
mod conversation;
#[path = "../credential_gateway.rs"]
mod credential_gateway;
#[path = "../credential_masking.rs"]
mod credential_masking;
#[path = "../credential_masking_doc.rs"]
mod credential_masking_doc;
#[path = "../delegated_parent.rs"]
mod delegated_parent;
#[path = "../deploy_cmd.rs"]
mod deploy_cmd;
#[path = "../deploy_host_key.rs"]
mod deploy_host_key;
#[path = "../deploy_login.rs"]
mod deploy_login;
#[path = "../deploy_output.rs"]
mod deploy_output;
#[path = "../deploy_precompile.rs"]
mod deploy_precompile;
#[path = "../deploy_service.rs"]
mod deploy_service;
#[path = "../deploy_spawn.rs"]
mod deploy_spawn;
#[path = "../deploy_teardown.rs"]
mod deploy_teardown;
#[path = "../dev_version_script.rs"]
mod dev_version_script;
#[path = "../dev_version_script_without_git.rs"]
mod dev_version_script_without_git;
#[path = "../doctor_interface_versions.rs"]
mod doctor_interface_versions;
#[path = "../doctor_json.rs"]
mod doctor_json;
#[path = "../doctor_memory_bound.rs"]
mod doctor_memory_bound;
#[path = "../doctor_programs.rs"]
mod doctor_programs;
#[path = "../e2e_capsule_instructions.rs"]
mod e2e_capsule_instructions;
#[path = "../e2e_formation_lead_folder.rs"]
mod e2e_formation_lead_folder;
#[path = "../e2e_install_pins.rs"]
mod e2e_install_pins;
#[path = "../e2e_lead_folder_read.rs"]
mod e2e_lead_folder_read;
#[path = "../e2e_pins.rs"]
mod e2e_pins;
#[path = "../e2e_pins_apply.rs"]
mod e2e_pins_apply;
#[path = "../e2e_pins_set.rs"]
mod e2e_pins_set;
#[path = "../e2e_preset_artifact.rs"]
mod e2e_preset_artifact;
#[path = "../e2e_resources_used.rs"]
mod e2e_resources_used;
#[path = "../e2e_roster_artifact.rs"]
mod e2e_roster_artifact;
#[path = "../e2e_roster_member_inference.rs"]
mod e2e_roster_member_inference;
#[path = "../e2e_roster_source_member.rs"]
mod e2e_roster_source_member;
#[path = "../egress_namespace_probe.rs"]
mod egress_namespace_probe;
#[path = "../env_allow_stripped.rs"]
mod env_allow_stripped;
#[path = "../eval_cmd.rs"]
mod eval_cmd;
#[path = "../eval_variant.rs"]
mod eval_variant;
#[path = "../formation_trace_tasks.rs"]
mod formation_trace_tasks;
#[path = "../github_rate_limit.rs"]
mod github_rate_limit;
#[path = "../help_cmd.rs"]
mod help_cmd;
#[path = "../host_call_panic.rs"]
mod host_call_panic;
#[path = "../host_paths.rs"]
mod host_paths;
#[path = "../index_cmd.rs"]
mod index_cmd;
#[path = "../inference_credential_rotation.rs"]
mod inference_credential_rotation;
#[path = "../inference_gateway.rs"]
mod inference_gateway;
#[path = "../inference_retry.rs"]
mod inference_retry;
#[path = "../inference_settings.rs"]
mod inference_settings;
#[path = "../install_attestation.rs"]
mod install_attestation;
#[path = "../install_default_source.rs"]
mod install_default_source;
#[path = "../install_grant.rs"]
mod install_grant;
#[path = "../install_lock.rs"]
mod install_lock;
#[path = "../install_locked_payload.rs"]
mod install_locked_payload;
#[path = "../install_script.rs"]
mod install_script;
#[path = "../installed_manifest_files.rs"]
mod installed_manifest_files;
#[path = "../limits.rs"]
mod limits;
#[path = "../list_cmd.rs"]
mod list_cmd;
