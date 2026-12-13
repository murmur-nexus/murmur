# murmur: rules for every agent and person

`mur` is a command line tool. The main evidence for a change is an end to end test that runs the real `mur` binary.

## Commands

- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo nextest run --profile class-capsule --workspace --features beta-all` runs every test that gives a true result inside a contained capsule
- `cargo nextest run --profile class-capsule -p murmur-cli -E 'binary_id(murmur-cli::<file>)'` runs one proof file
- `class-isolation` and `class-host` (see docs/content/contributing/test-classes.md) run on a prepared host, never in a capsule

## Who owns which path

| Path | Owner | Others |
|---|---|---|
| `contracts/*.md`, `crates/*/tests/e2e_*.rs`, `crates/*/tests/common/`, `crates/*/tests/golden/`, `crates/*/tests/fixtures/` | Plan | read only |
| `crates/*/tests/regress_*.rs` | Review | read only |
| everything else (`crates/*/src/`, `Cargo.toml`, `docs/`) | Build | |

A change to a protected path from the wrong owner is a violation. Verify checks it from a sealed commit.

- Never edit `.nexus/`; it is the board's own setup.
- Comment only what the code cannot say. No history: no rounds, versions or card numbers.

## Proof names

- `crates/murmur-cli/tests/e2e_<slug>.rs`, function `<name>`; a contract names it as `e2e_<slug>::<name>`
- a function starting `ns_` needs kernel isolation (namespaces) and runs on the host at Verify, in class `isolation`
- a function starting `host_` needs the host or a credential; Review hands over its exact command
- the shared helper is `crates/murmur-cli/tests/common/mod.rs`
