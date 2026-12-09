# Test classes

Every Murmur test has a **class**, which says where it can give a true result, and a **kind**,
which says what it exercises. A verification board, a capsule stage or a person can run one class
with plain nextest, and read the whole classification from one checked-in list.

## Classes

| Class | A test belongs here when | How the class is checked |
|---|---|---|
| `capsule` | It passes as a command inside a contained Murmur capsule given only what a capsule manifest can grant: the reference manifest `.config/capsule-class.yaml` | [`mur __capsule-class-check`](#check-the-capsule-class) runs it under that capsule's limits and reports `PASS` |
| `isolation` | It needs kernel isolation an unprivileged user gets on a host prepared like the runners of CI's `suite` jobs: user, mount, network or pid namespaces, a Landlock or seccomp assertion, a delegated cgroup scope, or a real contained `mur run` launch | It runs on the prepared host, in a delegated scope |
| `host` | It needs what a prepared host does not hand an unprivileged test process: root or `sudo`, a sysctl or AppArmor change, a program installed outside the repo and the Rust toolchain (a browser, `node`), internet egress or a provider key, the operator's real home, or a property of one machine | It runs on the host |

A test that could sit in two classes goes in the higher one (`capsule` → `isolation` → `host`).
An isolation test on a host that cannot isolate prints `[SKIP-HOST]` and passes, so one placed in
`capsule` by mistake is a false green; one placed too high only costs a capsule stage a test it
could have run.

<!-- test-classes:counts -->

The table is generated from `.config/test-classes.tsv` when the site is built, so it counts the
list as committed. `python3 -I scripts/test-classes.py list --counts` prints the same table from
the same file; with `--live` it counts what nextest lists now instead.

## Kinds

| Kind | Tests |
|---|---|
| `unit` | lib, bin and proc-macro test targets |
| `e2e` | integration-test files that run the shipped `mur` or `mur-roost`: the `[kinds] e2e` filterset in `.config/test-classes.toml` |
| `integration` | every other integration-test file |

`murmur-cli` has no lib target, so its integration tests reach its code only through `mur`. Every
one of its test files is `e2e` except the few the `[kinds] e2e` filterset in
`.config/test-classes.toml` subtracts, which run a script or stage a session in process.

## Test ids

A row's `binary_id` is the test binary nextest names, `<crate>::<binary>`. Most `murmur-cli` files
and every `mur-roost` file are modules of a merged binary (`cli_a_l`, `cli_m_z`, `in_process_a_l`,
`in_process_m_z`, `roost`; see [Integration-test binaries](index.md#integration-test-binaries)),
so their tests are `<file>::<test>` in that binary. Each merged `murmur-cli` binary also lists
its own copy of the `tests/common` unit tests, as `common::…`, in `isolation`. A rule selects a
merged file with `(binary_id(<crate>::<binary>) & test(/^<file>::/))`, several files of one binary
as `test(/^(<file>|<file>)::/)`, and one test as `test(=<file>::<test>)`. A file with a binary of
its own is `binary_id(<crate>::<file>)` and its tests keep their bare names.

## Where the classification lives

| File | Holds | Written by |
|---|---|---|
| `.config/nextest.toml` | the profiles `class-capsule`, `class-isolation` and `class-host`; each profile's `default-filter` is its class's rule | hand |
| `.config/test-classes.toml` | what each class needs and how it is checked, the `e2e` filterset, and the nextest configurations the list covers | hand |
| `.config/test-classes.tsv` | one row per test: `binary_id`, `test`, `class`, `kind`, `config`, `ignored` | `scripts/test-classes.py generate` only |
| `.config/e2e-baseline.json` | the [end to end coverage baseline](#end-to-end-coverage-baseline) and the [mutation sample](#mutation-sample) | `scripts/e2e-coverage.py` |

The list covers two configurations:

| `config` | nextest arguments | Why |
|---|---|---|
| `beta-all` | `--workspace --features beta-all` | CI's suite run |
| `no-default-features` | `-p murmur-cli --no-default-features --test new_roster` | CI's "Test a build without beta features" step: `murmur-cli`'s default holds every beta feature, and `new_roster`'s `a_build_without_beta_features_*` tests are compiled only without them |

Ignored tests are listed too, with `ignored` set to `true`.

## Run one class

```bash
cargo nextest run --profile class-capsule --workspace --features beta-all
cargo nextest run --profile class-capsule -p mur-roost       # -p and -E narrow the class
cargo nextest run --profile class-host --workspace --features beta-all -E 'kind(test) & test(/^unconfined::/)'
```

Each profile inherits `ci`: eight test threads whatever the host's core count (`--test-threads <n>`
overrides it), two retries, the five-minute slow-timeout, and a JUnit report that keeps passing
tests' output. The report is written to `target/nextest/class-<class>/junit.xml`, beside `ci`'s. A
filterset on the command line is intersected with the profile's `default-filter`;
`--ignore-default-filter` drops it.

Run `isolation` and `host` in a delegated cgroup scope, as CI does:

```bash
systemd-run --user --scope --quiet --collect -p Delegate=yes -p TasksMax=infinity -- \
  cargo nextest run --profile class-isolation --workspace --features beta-all
```

`python3 -I scripts/test-classes.py filter <class>` prints a class's filterset, for `-E` with
another profile.

### Check a run

```bash
python3 -I scripts/test-classes.py audit target/nextest/class-capsule/junit.xml --class capsule
```

`audit` prints one line per problem and then the totals `run`, `failed`, `host-skips`,
`other-skips` and `outside-class`. It fails on:

- a failed test
- a test outside the named class
- a host-skip line: `[SKIP-HOST]`, `SKIP — PROVES NOTHING`, or a line starting `skipping`

A `[SKIP]` line marks a missing local program or fixture, such as `no python3 on PATH`; `audit`
counts it and does not fail on it.

## Check the capsule class

A test is `capsule` class when it passes under the limits of the reference capsule,
`.config/capsule-class.yaml`, a capsule manifest:

| Setting | Value | Why |
|---|---|---|
| `containment` | absent: the default floor, `scoped` | the tier a capsule gets unless it asks for more |
| `network` | absent: loopback only | |
| `filesystem.workdir_exec` | `true` | a capsule that builds and runs its tests runs them from its work folder, and tests run programs they write to their temporary folder. The session is reported `advisory`; the tier stays `scoped`'s |
| `resources` | `memory_bytes` 64 GiB, `cgroup_memory_bytes` 8 GiB, `cgroup_pids_max` 2048 | the runtime reserves far more address space than it uses, and one capsule runs `--jobs` tests at once |
| `shell.allow` | the programs capsule-class tests start | each entry is commented with the tests that need it |

The reference capsule is lent nothing: `host_paths` is a key of `~/.murmur/config.yaml`, not of a
manifest.

`mur __capsule-class-check` runs every test of a nextest list under those limits:

```bash
cargo nextest list --profile class-capsule --workspace --features beta-all \
  --message-format json > /tmp/capsule-class.json
target/debug/mur __capsule-class-check --nextest-list /tmp/capsule-class.json
```

| Flag | Default | Effect |
|---|---|---|
| `--nextest-list <file>` | required | `cargo nextest list --message-format json` output, or `-` for stdin. Only tests whose `filter-match` is `matches` run; an `ignored` one runs with `--include-ignored` |
| `--reference <manifest>` | `.config/capsule-class.yaml` | the reference capsule |
| `--work-folder <dir>` | the current directory | the tests' accessible root, as a capsule's work folder |
| `--json` | off | one JSON object, format `murmur.capsule-class-check/1` |
| `--jobs <n>` | the available cores | test processes run at once |
| `--timeout <secs>` | `120` | how long one test runs alone before it is `timed-out` |

| Exit code | Meaning |
|---|---|
| 0 | every test passes |
| 1 | a test does not pass |
| 2 | unusable input, or a host where the reference capsule's sandbox cannot be installed; the reason carries the diagnostic code and hint |

The report:

```text
ran in: host
limits: .config/capsule-class.yaml as mur run applies it here (containment advisory, landlock+seccomp)
wider than that capsule:
  - /work/target/debug/deps/capsule_runtime-5a12… runs as an allowed program (folder /work/target/debug/deps) (the test binary of capsule-runtime)
refused: capsule-runtime formation_launch::tests::a_door_naming_another_session_is_not_ready: denied read /etc/resolv.conf (no manifest key grants it; containment: sealed binds it)
run 29 passes 24 refused 5 fails-on-host 0 fails 0 timed-out 0
CHECK FAILED
```

### Where it runs

| `ran in` | When | Limits the tests run under |
|---|---|---|
| `host` | anywhere but inside a capsule | the reference manifest's policy, Landlock rules, seccomp filter, namespaces and cgroup scope, made by the runtime's own code as `mur run` makes them on this host |
| `capsule` | inside a Murmur capsule's command: `MURMUR_RUNTIME_DIR` is set and the process has `no_new_privs` and a seccomp filter | the enclosing capsule's, narrowed by the reference capsule's Landlock rules. Network reach and environment stay the enclosing capsule's |

`wider than that capsule` lists every place the limits are wider than the reference capsule's:

- each test binary, and each program of its package the list names, runs as an allowed program
- a package folder or build output folder outside the work folder is readable, and the build
  output's `tmp/` (`CARGO_TARGET_TMPDIR`) writable
- inside a capsule: the enclosing capsule's network reach, environment, temporary and home
  folders, and its whole filesystem when the Landlock narrowing is refused, with the error

### Verdicts

Each suite's tests run in batches, one test at a time per process. A test that fails or does not
report in its batch runs again alone, and only a test that fails alone fails.

| Verdict | Meaning |
|---|---|
| `passes` | it passes under the reference capsule's limits |
| `refused` | it fails alone under them. On the host it passes alone unconfined; inside a capsule, a denied access is named for it |
| `fails-on-host` | on the host, it fails alone unconfined too: a host problem, not a capsule one |
| `fails` | inside a capsule, it fails alone and no denied access could be named. Run the check on the host to tell the two apart |
| `timed-out` | it runs past `--timeout` alone |

### How a denied access is named

A refused test runs alone again under the reference capsule with one candidate added at a time.
The candidate that alone makes it pass is the denied access, reported with
`how: "passes when only this is added"`:

1. each path the test's output reports as `Permission denied` or `could not be read`
2. each `/etc` file the `sealed` tier binds and `scoped` does not grant, read
3. the invoking user's real `$HOME`, read
4. the host `/tmp`, write
5. an unconfined launch: `unconfined-only`

Each path the output names is reported too, with `how: "named in the test's output"`. Each
denied access carries the grant that gives it:

| `grant` | Means |
|---|---|
| `no manifest key grants it; containment: sealed binds it` | an `/etc` file only the `sealed` tier's composed root carries |
| `no manifest key grants it; host_paths in ~/.murmur/config.yaml lends a folder` | a folder outside the work folder only the operator can lend |
| `only an unconfined launch` | nothing short of `containment: unconfined` |

Inside a capsule a candidate cannot widen past the enclosing capsule, so the output-named paths
are what names most denied accesses there.

### A refused test

A refused test is changed so it needs only what the reference capsule grants, or moved, and then
the list is [regenerated](#regenerate-the-list):

| Refused for | Do |
|---|---|
| a program on `PATH` | add it to the reference's `shell.allow`, with a comment naming the test |
| `/etc/resolv.conf`, for a name such as `localhost` | connect to an address literal such as `127.0.0.1` |
| anything else no manifest key grants | in `.config/nextest.toml`, add a `binary_id(…) & test(=<name>)` term (`test(=<file>::<name>)` in a merged binary) to the `not (…)` group that ends `class-capsule`'s filter and to the last group of `class-isolation`; a small test file moves whole |

## Classify a new test file

A new file under `crates/murmur-cli/tests/` or `crates/mur-roost/tests/` is built only once a test
binary declares it (see [Integration-test binaries](index.md#integration-test-binaries)); until
then `check` fails on it:

```text
orphan: crates/murmur-cli/tests/zz_new.rs is compiled by no test binary of murmur-cli, so none of
its tests run; declare it in a merged binary's tests/<binary>/main.rs as
`#[path = "../zz_new.rs"] mod zz_new;`, or give it a [[test]] target in crates/murmur-cli/Cargo.toml
```

Once it is built, `check` (which runs in CI's `suite (1/3)` job) fails on a test that no class
selects, or that two classes select:

```text
unclassified: mur-roost::roost zz_new::probe (config beta-all) is in no class; add a term selecting
(binary_id(mur-roost::roost) & test(/^zz_new::/)) to one class profile's default-filter in
.config/nextest.toml, …
```

1. Run `python3 -I scripts/test-classes.py scan` and read the file's line: the markers found in
   its source and in the `tests/common` helpers it calls, and the class they suggest. A merged
   file's line names its binary and then the file; `scan --json` gives it as `binary_id` and
   `module`.
2. Add the file to the `default-filter` of the class it needs: in a merged binary, to the
   alternation of that binary's `(binary_id(<crate>::<binary>) & test(/^(…)::/))` term in that
   class, or a new such term; for a binary of its own, `| binary_id(<crate>::<file>)`. Split a
   large file that mixes classes with `test(=<file>::<name>)` or `test(/<regex>/)` terms, one term
   in each class; otherwise put the whole file in the higher class.
3. A new `murmur-cli` file that does not run `mur`, or a `mur-roost` file that runs `mur-roost`,
   also needs an edit to `[kinds] e2e` in `.config/test-classes.toml`.
4. For `capsule`, list the file's tests with `cargo nextest list --message-format json -E 'kind(test) & test(/^<file>::/)'`
   (`-E 'binary_id(<crate>::<file>)'` for a binary of its own) and run
   [`mur __capsule-class-check`](#check-the-capsule-class) on the list: it must print `PASS`.
5. Regenerate the list and commit it with the rule.

## Regenerate the list

```bash
python3 -I scripts/test-classes.py generate        # rewrites .config/test-classes.tsv
python3 -I scripts/test-classes.py check --strict  # exits 0 when the list matches the rules
```

`generate` refuses to write while any test is unclassified or in two classes. `check` reports rows
added, removed or reclassified since the list was written; CI does not fail on that drift, and
`--strict` does. `list [--class C] [--kind K] [--json | --counts]` reads the checked-in list, and
`--live` recomputes it from nextest. The [counts table](#classes) on this page follows the list, so
nothing on the page needs editing after `generate`.

`generate`, `check` and `list --live` build the `no-default-features` `new_roster` binary, which
replaces `target/debug/mur` with a build that has no beta features. Do not run them beside a test
run that uses the same target directory: that run's capsule launches fail with `E-RUN-066`. The
next default build, `cargo build -p murmur-cli --bin mur`, puts the full `mur` back.

| Exit code | `test-classes.py` and `e2e-coverage.py` |
|---|---|
| 0 | ok |
| 1 | a finding: an unclassified or doubly classified test, drift under `--strict`, an audit problem |
| 2 | unusable input: a missing or malformed TOML, TSV or JUnit file, nextest failing, an unknown class |

## End to end coverage baseline

End to end line coverage is the line coverage of workspace source compiled into `mur` and
`mur-roost`, measured while the `e2e` tests run. Test binaries' own code is not counted.

| Number | Tests run | Lines covered |
|---|---|---|
| `all_e2e` | every `e2e` test | 79,724 of 101,845 (78.28%) |
| `capsule_e2e` | the `capsule`-class `e2e` tests: the floor a capsule stage can be held to | 16,957 of 101,845 (16.65%) |

`.config/e2e-baseline.json` records both numbers with the commit, the command, the instrumented
run's pass and fail counts, each test that failed under instrumentation, and a per-crate breakdown.
On an 8-core host the instrumented build takes about 35 minutes and the test runs about 65.
To reproduce it, give the script its own target directory; an instrumented build cannot share one
with a normal build:

```bash
python3 -I scripts/e2e-coverage.py --target-dir ~/.cache/cov-target \
  --profiles ~/.cache/cov-profiles --out .config/e2e-baseline.json --keep-going \
  --recheck-target-dir target
```

The script:

1. builds the workspace with `-C instrument-coverage` for the host target only, so nothing built
   for `wasm32` is instrumented
2. runs the `capsule`-class `e2e` tests, then the `isolation` and `host` ones, each in a delegated
   scope
3. replaces the profile runtime's start-up `setenv` call in the instrumented `mur` and `mur-roost`
   with a no-op (see [Known limits](#known-limits))
4. merges the profiles with `llvm-profdata` from the `llvm-tools` rustup component
5. exports the summary with `llvm-cov export` for the `mur` and `mur-roost` objects

| Flag | Effect |
|---|---|
| `--target-dir <dir>` | the instrumented build's target directory |
| `--profiles <dir>` | where the profiles, JUnit reports and exports go |
| `--out <json>` | the `murmur.e2e-baseline/1` file to write |
| `--only <filterset>` | intersect every part with one more filterset |
| `--keep-going` | record a test that fails under instrumentation instead of exiting 1 |
| `--recheck-target-dir <dir>` | re-run each such test once on a normal build and record whether it passes |
| `--build-only`, `--report-only` | stop after the build; merge and export a previous run's profiles |

### Mutation sample

The baseline's `mutation_sample` section records a `cargo-mutants` run on one `murmur-cli` source
file, scored by that crate's `e2e` tests alone: the caught, missed, timeout and unviable counts, the
missed mutants, the command and why the file was chosen. It reports how much of the file the end to
end tests pin down; no CI job reads it.

## Known limits

| Limit | Effect |
|---|---|
| The instrumented `mur` is patched | the profile runtime sets `__LLVM_PROFILE_RT_INIT_ONCE` in every instrumented process, and `mur`'s guest workers refuse to start with any variable set, so every capsule launch would fail. `e2e-coverage.py` replaces that one `setenv` call with a no-op in the instrumented `mur` and `mur-roost`, and records it in `profile_runtime_patch` |
| Profiles from children that clear their environment or run confined | `mur`'s guest workers and capsule commands can lose `LLVM_PROFILE_FILE`, or may not write where it points; their lines count as uncovered. The script deletes the stray `default*.profraw` files such children leave and records how many in `stray_profiles` |
| Instrumentation-only failures | an instrumented build is slower, and a test with a tight deadline can fail under it; `failed_under_instrumentation` lists each with `passes_uninstrumented` |
| `race-windows` tests | the 4 tests compiled only with the `race-windows` feature, which `scripts/test.sh` turns on and CI does not, are outside the list. Their files' rules classify them (`isolation`) when they are built |
| `host` tests that need a host without a sealed root | the `capsule-runtime` `sandbox::linux_integration_tests::kernel_full_*` tests in `class-host` need Landlock with no sealed root. A host that can build a sealed root, as one prepared like CI's does, makes them print a host-skip line, so `audit --class host` fails there |
| Classes are checked by running them | a `capsule` test that passes under the reference capsule without proving anything there would be missed; `mur __capsule-class-check` catches failures, and `audit` catches host-skip lines in a nextest run's report |

The `race-windows` tests:

| Binary | Test |
|---|---|
| `murmur-cli::in_process_a_l` | `keep_working::a_task_that_finishes_inside_the_deadlines_termination_still_ends_deadline_reached` |
| `murmur-cli::in_process_a_l` | `formation_lifeline::a_task_cancelled_inside_the_formations_termination_still_ends_formation_ended` |
| `murmur-cli::workdir_breach_window` | `a_breach_the_poll_never_saw_still_ends_the_session_with_the_ceiling_error` |
| `murmur-cli::workdir_breach_window` | `a_session_under_its_ceiling_still_ends_ok_with_the_poll_held` |
