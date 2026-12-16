# Contributing

Contributions are welcome. Start with the
[contributor guidelines](https://github.com/murmur-nexus/murmur/blob/main/.github/CONTRIBUTING.md),
which cover commit sign-off (DCO), employer contributions, and how reviews work.

Every PR needs a `release-note` block in its description (or `NONE` for changes
with no user-facing impact) — CI validates this automatically and comments on
the PR if the block is missing or malformed.

## Adding a beta feature

When a new capability is not ready for all users, gate it behind a Cargo feature and a runtime
flag. The Cargo feature joins `beta-all`, which `murmur-cli`'s `default` enables, so the feature
ships in every release build, `cargo install --locked murmur-cli` and `cargo build`, refused until the user
enables its flag. Only a `--no-default-features` build leaves it out. The full lifecycle:

```
private branch / draft PR
       ↓
Cargo feature: beta-<name>    ← in beta-all, so in every default and release build;
                                hidden and refused until enabled
       ↓
mur beta enable <name>        ← user opts into the public beta
       ↓
graduate: remove the table row and the #[cfg] guards
       ↓
(optional) remove Cargo feature if it is now core behaviour
```

### Step 1 — Add a Cargo feature

In `crates/murmur-cli/Cargo.toml`, add the feature and list it in `beta-all`. `default` enables
`beta-all`, so the next release ships the feature behind its flag:

```toml
[features]
default = ["beta-all"]
beta = []
beta-blueprint = ["beta"]   # ← add one line per new feature
beta-all = ["beta-blueprint"]
```

### Step 2 — Add a row to the beta table

In `crates/murmur-cli/src/beta.rs`, add a row to `KNOWN_BETA_FEATURES`. The row is not behind
`#[cfg]`: every build knows every beta name.

```rust
BetaFeature {
    name: "blueprint",
    cargo_feature: "beta-blueprint",
    description: "Blueprint file support in taskflow stage slots (preview)",
    commands: &["blueprint"],
    built: cfg!(feature = "beta-blueprint"),
},
```

A test fails when a `beta-*` Cargo feature and the table disagree.

### Step 3 — Gate the code

Wrap the new commands and handlers in `#[cfg(feature = "beta-blueprint")]`. Each subcommand named
in the row's `commands` is then refused, along with its `--help`, until the user enables the
feature. In `main.rs`, hide it from `mur --help` while it is disabled:

```rust
#[cfg(feature = "beta-blueprint")]
if !beta_config.is_enabled("blueprint") {
    cmd = cmd.mut_subcommand("blueprint", |sc| sc.hide(true));
}
```

A feature that only adds a form to an existing command leaves `commands` empty and refuses that
form itself, as `mur new "<task>"` does.

### Step 4 — Graduate to stable

When the feature is ready for all users:

1. Remove the row from `KNOWN_BETA_FEATURES` in `beta.rs`.
2. Remove the `#[cfg(feature = "beta-blueprint")]` guards and the block that hides the subcommand.
3. Remove the `beta-blueprint` Cargo feature and its `beta-all` entry.

## Running tests

Run the unit tests plus the integration suites for the area you touched before submitting. [Test classes](test-classes.md) says which tests need an isolating host and how to run one class:

```bash
cargo test --workspace --lib --bins     # unit tests across all crates
cargo nextest run -p murmur-cli --features beta-all -E 'kind(test) & test(/^build::/)'   # one test file
cargo test --workspace --no-fail-fast   # the full suite
```

Run the full suite with `--no-fail-fast`. Plain `cargo test` stops at the first test binary that
fails and never runs the binaries after it, and its output reports the failure without saying what
it skipped — the workspace builds dozens of test binaries. The last lines of a run tell the two
apart:

| The run ends with | Meaning |
|---|---|
| `error: N targets failed:` (`error: 1 target failed:` for one) and one `` `-p <crate> --test <name>` `` line per failed target | Every test binary ran; that list is the whole set of failures |
| `error: test failed, to rerun pass …` with no `targets failed` list | The run stopped at that binary; the binaries after it never ran |

To count how many binaries a stopped run never reached, compare the binaries a full run executes
with the ones the stopped run started, using the same package selection as the stopped run. Cargo
prints its `Running` lines to standard error, so save a run with `2>&1`, for example
`cargo test --workspace 2>&1 | tee stopped-run.log`:

```bash
cargo test --workspace --no-run 2>&1 | grep -c '^ *Executable'   # binaries a full run executes
grep -c '^ *Running' stopped-run.log                               # binaries the stopped run started
```

The difference is the number of binaries the stopped run did not reach.

### Integration-test binaries

Most files under `crates/murmur-cli/tests/` and every file under `crates/mur-roost/tests/` are
modules of a merged test binary. Both crates set
`autotests = false`, so a file is built only when a binary declares it; `python3 -I
scripts/test-classes.py check`, which CI runs, fails on a file no binary builds.

| Binary | Holds |
|---|---|
| `cli_a_l`, `cli_m_z` | `murmur-cli` files, `a`–`l` and `m`–`z`, whose tests run `mur` and other programs as child processes only |
| `in_process_a_l`, `in_process_m_z` | `murmur-cli` files, `a`–`l` and `m`–`z`, with a test that stages or launches a session in the test process, under the one scratch `$HOME` that `tests/common` sets for the process |
| `roost` | every `mur-roost` file |
| a binary named after its file | each `murmur-cli` file that cannot share a merged binary, and every `capsule-runtime` file |

A `murmur-cli` file has a binary of its own, as a `[[test]]` target in
`crates/murmur-cli/Cargo.toml` with its reason, when:

- its tests change process-wide state other than `$HOME`;
- they assert on a process-wide counter, on the cgroup `mur` starts in, or on what exists under
  `$HOME`;
- they delete something under `$HOME`;
- they re-run their own binary; or
- CI builds the file again under other features.

Under `cargo test` the tests of one binary are threads of one process, which is why the files are
grouped by the process state their tests touch. Each `tests/<binary>/main.rs` states which files
belong in it. A merged file is module `<file>` of its binary, so its tests are named
`<file>::<test>` and `tests/common` is `crate::common`. To add a file, declare it in the binary it
belongs in as `#[path = "../<file>.rs"] mod <file>;`, then give it a class (see
[Test classes](test-classes.md#classify-a-new-test-file)).

Run one test file:

| The file is | nextest | `cargo test` |
|---|---|---|
| a member of a merged binary | `cargo nextest run -p murmur-cli --features beta-all -E 'kind(test) & test(/^<file>::/)'` | `cargo test -p murmur-cli --features beta-all --test <binary> <file>::` |
| a `mur-roost` file | `cargo nextest run -p mur-roost -E 'kind(test) & test(/^<file>::/)'` | `cargo test -p mur-roost --test roost <file>::` |
| a `murmur-cli` binary of its own | `cargo nextest run -p murmur-cli --features beta-all -E 'binary_id(murmur-cli::<file>)'` | `cargo test -p murmur-cli --features beta-all --test <file>` |
| a `capsule-runtime` file | `cargo nextest run -p capsule-runtime -E 'binary_id(capsule-runtime::<file>)'` | `cargo test -p capsule-runtime --test <file>` |

`kind(test)` keeps the filter off `mur`'s own unit tests, whose module paths can share a file's
name. `<file>::` is a substring filter to `cargo test`, so it can also match a test in another file
whose module path holds `<file>::`. `grep -l 'mod <file>;' crates/*/tests/*/main.rs` names a merged
file's binary.

Every PR that changes behavior must include tests — see the testing section of the
[contributor guidelines](https://github.com/murmur-nexus/murmur/blob/main/.github/CONTRIBUTING.md#testing-your-change)
for where tests go and how much coverage is expected. No test reads a `murmur-artifacts`
checkout. A contract that repository owns belongs in a test there, where the change that breaks it
is the change that reddens it.

CI runs the full workspace suite, with every beta feature on, once on every pull request and every
push to `main`, split across three `suite` jobs that run in parallel:

| Job | What it runs | It fails when |
|---|---|---|
| `suite (1/3)`, `suite (2/3)`, `suite (3/3)` | One third of the suite each, selected by nextest's `--partition slice:<K>/3`, inside a delegated scope. `suite (1/3)` also checks that [every test has a class](test-classes.md) and runs `new_roster` on a `--no-default-features` build, which has no beta features | a test fails, or prints a `[SKIP-HOST]` line |
| `cargo-test` | Nothing of its own: it is the check `main` requires before a merge | any `suite` job failed or was cancelled |
| `escape-conformance` | The tier assertions for `scoped` and `sealed`, the escape probe, and the [escape-conformance gate](../reference/containment.md#the-escape-conformance-harness) at both classes | the runner does not reach a class, the probe or the gate fails |

Each `suite` job and `escape-conformance` first makes its runner a host that installs `scoped`
and `sealed`: it grants user namespaces to the checkout's `mur` and delegates cgroup controllers
to a lingering systemd user manager. `escape-conformance` then asserts each class with
`mur run --explain-scope --json` and `mur doctor --json`; a class the runner does not reach fails
the job at that step. The [scripts they run](https://github.com/murmur-nexus/murmur/blob/main/.github/scripts/README.md)
print what they found at every step.

These jobs are regression evidence. A GitHub runner is a virtual machine, so their records are not
release evidence. Release evidence comes from a bare host, following the
[resource-limits manual verification](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/resource-limits-manual-verification.md)
procedure.

A Transit board can prove the same isolation tests through a card, outside any capsule: see
[Isolation tests on a board](isolation-tests.md).

## Changing a WIT interface

The repository commits compiled WASM components (test fixtures and the escape-conformance
driver), each built against a WIT directory under `crates/capsule-runtime/wit/`. A component built
against an interface version the tree no longer declares stops loading, so a version bump has to
rebuild every component that uses the bumped package.
[`components.list`](https://github.com/murmur-nexus/murmur/blob/main/crates/capsule-runtime/wit/components.list)
names each committed component, the WIT directory it builds against, and the crate it is built
from.

Run these from the repository root:

| Command | What it does |
|---|---|
| `scripts/rebuild-components.sh --check` | Writes nothing. Names every component whose `murmur:*` interface versions differ from the ones its WIT directory declares, with the command that rebuilds it, and exits 1 if any differ |
| `scripts/rebuild-components.sh <name>` | Rebuilds one component from source and copies it over its committed file |
| `scripts/rebuild-components.sh` | Rebuilds every component the list does not mark `frozen:` |

Rebuilding needs the `wasm32-wasip2` target (`rustup target add wasm32-wasip2`). The check does
not need it. Commit the files a rebuild rewrites. A rebuild can change a component's bytes without
changing its interfaces, for example when you build with a different Rust toolchain, so to keep
the diff small, commit only the components `--check` named before the rebuild.

The same check runs in `cargo test --workspace`, and as the `wit-components` CI job on any pull
request that changes `crates/capsule-runtime/wit/`. Both also fail on a committed `.wasm` under
`crates/` that no line in `components.list` names, so a new committed component needs a line
there. The columns are described at the top of the file. The full bump procedure, including the
`murmur-artifacts` rebuild, is in
[`wit/VERSIONING.md`](https://github.com/murmur-nexus/murmur/blob/main/crates/capsule-runtime/wit/VERSIONING.md).

## Optional allocator features

A default build of `mur` uses the system allocator. Two optional features on `murmur-cli` swap in
a different one, and a third builds the tool that compares them:

| Feature | Effect |
|---|---|
| `jemalloc` | `mur` allocates through jemalloc |
| `mimalloc` | `mur` allocates through mimalloc, unless `jemalloc` is also on, which wins |
| `alloc-bench` | Builds the `mur-alloc-bench` binary, which times component compilation and the runtime's per-session allocation churn |

Every build of `mur` already needs a C compiler, because some of its dependencies ship C and
assembly, and on Linux the libseccomp development package, because `mur` links libseccomp;
[BUILD.md](https://github.com/murmur-nexus/murmur/blob/main/BUILD.md) names both packages for each distribution. `jemalloc` adds one more tool: it configures and builds jemalloc from source, so
`--features jemalloc` and any `--all-features` build also need `make` on `PATH`.

To compare the three allocators on your own machine:

```bash
scripts/alloc-bench.sh                      # 15 rounds, ~10 minutes with a warm target directory
scripts/alloc-bench.sh --cpu 3 --rounds 21  # different core, more rounds
```

The script builds all three configurations into separate target directories, runs them one round
each per pass pinned to a single core with `taskset`, and prints a table of median component
compile time and median per-session allocation time with the per-round spread. Raw per-round
figures are left at `target/alloc-bench/rounds.tsv`. The measurement resolves differences of a few
percent, so run it on an otherwise idle machine: when the system row's own min/max spans more than
about 10%, the run is measuring the scheduler rather than the allocator.

## Formatting and lints

CI also runs a `lint` job on every push and pull request:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy --workspace --all-targets --no-default-features -- -D warnings
```

Run all three locally before submitting a PR:

| Clippy run | What it checks |
|---|---|
| `--all-features` | Code behind every feature, the allocator features above included |
| `--no-default-features` | The build with no beta features, where code only a feature uses must be behind that feature |

 An `#[allow(...)]` is acceptable
when the lint's default judgment is wrong at that specific site, but it needs a comment saying why
— a bare `#[allow(...)]` with no justification, or a crate-level `#![allow(...)]`, will not pass
review.
