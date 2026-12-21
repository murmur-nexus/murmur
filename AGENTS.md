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
| `crates/*/tests/` except `regress_*.rs` and the registries, `AGENTS.md`, `rust-toolchain*` | Plan | read only |
| `crates/*/tests/regress_*.rs` | Review | read only |
| test registries: `.config/nextest.toml`, `crates/*/tests/<binary>/main.rs` | whoever adds a test file declares it there | |
| `.config/test-classes.tsv` | Plan adds lines, changes none | |
| everything else (`crates/*/src/`, `Cargo.toml`, `docs/`) | Build | |

A change to a protected path from the wrong owner is a violation. Route seals the protected files after Plan, and Guard checks them against those hashes.

Build may also add a new test when the request asks for one, or for a regression no existing test would catch, with its registry line and `.config/test-classes.tsv` row. It changes or removes an existing test only where the kind of card allows that and the request names the lines.

- Never edit `.nexus/`; it is the board's own setup.
- Comment only what the code cannot say. No history: no rounds, versions or card numbers.

## Proof names

- `crates/murmur-cli/tests/e2e_<slug>.rs`, function `<name>`; named as `e2e_<slug>::<name>`
- a function starting `ns_` needs kernel isolation (namespaces) and runs on the host at Verify, in class `isolation`
- a function starting `host_` needs the host or a credential; Review hands over its exact command
- the shared helper is `crates/murmur-cli/tests/common/mod.rs`
