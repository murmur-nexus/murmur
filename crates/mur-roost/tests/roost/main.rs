//! Every integration test file of `mur-roost`, one module per file, in one binary. Each test
//! starts its own `mur-roost` as a child process on a port of its own, so the files share the
//! process without sharing state.
//!
//! Add a file by declaring it below as `#[path = "../<file>.rs"] mod <file>;`, in sorted order:
//! `autotests = false` builds no file that is not declared, and `scripts/test-classes.py check`
//! fails on one. Its tests are then `<file>::<test>`, and `tests/common` is `crate::common`.

#[path = "../common/mod.rs"]
mod common;

#[path = "../delegation_bounds.rs"]
mod delegation_bounds;
#[path = "../machine_ceiling.rs"]
mod machine_ceiling;
#[path = "../permission.rs"]
mod permission;
#[path = "../registration.rs"]
mod registration;
#[path = "../restart_census.rs"]
mod restart_census;
#[path = "../spawn_binding.rs"]
mod spawn_binding;
#[path = "../spawn_envelope.rs"]
mod spawn_envelope;
#[path = "../version_output.rs"]
mod version_output;
